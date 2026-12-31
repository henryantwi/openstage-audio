//! Receives an OSA stream, saves each channel to a WAV file, and reports what the
//! network did to it.

use std::error::Error;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use osa_protocol::{Header, SampleFormat};
use osa_recorder::{Feeder, I24, Pcm, Stats};
use osa_test_signal::tone;
use osa_transport::{Audio, DEFAULT_PORT, Outcome, Requester, StreamReceiver, prioritise_thread};
use socket2::SockRef;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Holds about half a second of 48 channels while this program is busy.
const SOCKET_BUFFER: usize = 4 << 20;
/// The stream is over when nothing has arrived for this long.
const SILENCE_LIMIT: Duration = Duration::from_secs(3);

const USAGE: &str = "\
Receives an OSA stream and saves each channel to its own WAV file.
Stops by itself 3 seconds after the sender stops.

Usage: osa-receive [options]

  --verify          Check every sample against osa-send's test tones
  --no-save         Do not write WAV files
  --from <address>  Only accept packets from this computer
  --port <n>        UDP port to listen on (default: 47800)
  --out <folder>    New folder for the WAV files (default: received/<time>)";

#[derive(Default)]
struct Options {
    verify: bool,
    no_save: bool,
    from: Option<IpAddr>,
    port: Option<u16>,
    out: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Option<Options>> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--verify" => options.verify = true,
            "--no-save" => options.no_save = true,
            "--from" => options.from = Some(value()?.parse()?),
            "--port" => options.port = Some(value()?.parse()?),
            "--out" => options.out = Some(value()?.into()),
            _ => return Err(format!("unknown option {arg}\n\n{USAGE}").into()),
        }
    }
    Ok(Some(options))
}

/// This computer's address on the network it uses by default.
fn local_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Connecting a UDP socket sends nothing. It only picks a route.
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Feeds the WAV writer in the stream's own sample format.
enum Samples {
    Int24(Feeder<I24>, Vec<I24>),
    Int32(Feeder<i32>),
}

struct Saver {
    samples: Samples,
    stats: Arc<Stats>,
    writer: JoinHandle<osa_recorder::Result<()>>,
}

impl Saver {
    fn new(folder: &Path, info: &Header) -> Result<Self> {
        std::fs::create_dir_all(folder)?;
        let channels = usize::from(info.total_channels);
        let stats = Arc::new(Stats::new(channels));
        fn start<T: Pcm>(
            folder: &Path,
            info: &Header,
            stats: &Arc<Stats>,
        ) -> Result<(Feeder<T>, JoinHandle<osa_recorder::Result<()>>)> {
            let channels = info.total_channels.into();
            let (feeder, recorder) =
                osa_recorder::create(folder, channels, info.sample_rate, Arc::clone(stats))?;
            Ok((feeder, std::thread::spawn(move || recorder.run())))
        }
        let (samples, writer) = match info.format {
            SampleFormat::Int24 => {
                let (feeder, writer) = start(folder, info, &stats)?;
                (Samples::Int24(feeder, Vec::new()), writer)
            }
            SampleFormat::Int32 => {
                let (feeder, writer) = start(folder, info, &stats)?;
                (Samples::Int32(feeder), writer)
            }
        };
        Ok(Self {
            samples,
            stats,
            writer,
        })
    }

    fn push(&mut self, samples: &[i32]) {
        match &mut self.samples {
            Samples::Int24(feeder, scratch) => {
                scratch.clear();
                scratch.extend(samples.iter().map(|s| I24::new_unchecked(s >> 8)));
                feeder.push(scratch);
            }
            Samples::Int32(feeder) => feeder.push(samples),
        }
    }

    /// Finishes the files and returns how many frames the disk was too slow for.
    fn finish(self) -> Result<u64> {
        self.stats.stop.store(true, Release);
        let written = self.writer.join().expect("the writer thread panicked");
        written.map_err(|err| format!("could not write the WAV files: {err}"))?;
        Ok(self.stats.dropped_frames.load(Relaxed))
    }
}

/// Everything done with audio once it is back in order.
#[derive(Default)]
struct Sink {
    saver: Option<Saver>,
    /// Sample rate and the bits that survive transport, when verifying.
    verify: Option<(u32, i32)>,
    channels: usize,
    frames: u64,
    missing_samples: u64,
    wrong_samples: u64,
}

impl Sink {
    fn take(&mut self, audio: Audio) {
        self.frames += (audio.samples.len() / self.channels) as u64;
        self.missing_samples += audio.present.iter().filter(|&&p| !p).count() as u64;
        if let Some((rate, mask)) = self.verify {
            let frames = audio.samples.chunks_exact(self.channels);
            let present = audio.present.chunks_exact(self.channels);
            for (n, (samples, present)) in frames.zip(present).enumerate() {
                let frame = audio.timestamp + n as u64;
                for (channel, (&sample, &present)) in samples.iter().zip(present).enumerate() {
                    let right = !present || sample == tone(channel, frame, rate) & mask;
                    self.wrong_samples += u64::from(!right);
                }
            }
        }
        if let Some(saver) = &mut self.saver {
            saver.push(audio.samples);
        }
    }
}

/// Returns whether all the audio arrived and was right.
fn run() -> Result<bool> {
    let Some(options) = parse_options(std::env::args().skip(1))? else {
        println!("{USAGE}");
        return Ok(true);
    };
    let folder = match &options.out {
        Some(folder) => folder.clone(),
        None => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            PathBuf::from("received").join(now.to_string())
        }
    };
    if !options.no_save && folder.exists() {
        return Err(format!("{} already exists", folder.display()).into());
    }
    let quit = Arc::new(AtomicBool::new(false));
    let on_ctrl_c = Arc::clone(&quit);
    ctrlc::set_handler(move || on_ctrl_c.store(true, Relaxed))?;

    let port = options.port.unwrap_or(DEFAULT_PORT);
    let socket = UdpSocket::bind(("0.0.0.0", port))?;
    SockRef::from(&socket).set_recv_buffer_size(SOCKET_BUFFER)?;
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    match local_address() {
        Some(address) => println!("This computer's address: {address}"),
        None => println!("This computer does not seem to be on a network."),
    }
    println!("Waiting for audio on UDP port {port} (Ctrl+C to stop)");

    let mut receiver = StreamReceiver::new();
    let mut requester = Requester::for_receiver();
    let started = Instant::now();
    let mut sender: Option<SocketAddr> = None;
    let mut sink = Sink::default();
    let mut source: Option<IpAddr> = None;
    let mut strangers = 0_u64;
    let mut last_packet = Instant::now();
    let mut ending = "stopped by you";
    let mut buffer = [0; 2048];
    prioritise_thread();
    while !quit.load(Relaxed) {
        if source.is_some() && last_packet.elapsed() > SILENCE_LIMIT {
            ending = "the sender stopped";
            break;
        }
        let (length, from) = match socket.recv_from(&mut buffer) {
            Ok(received) => received,
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                continue;
            }
            // Windows reports some harmless network messages as errors.
            Err(err) if matches!(err.kind(), ErrorKind::ConnectionReset) => continue,
            // A datagram too big for the buffer cannot be ours.
            Err(err) if err.raw_os_error() == Some(10_040) => continue,
            Err(err) => return Err(err.into()),
        };
        let wanted = options.from.is_none_or(|address| from.ip() == address);
        if !wanted || source.is_some_and(|source| source != from.ip()) {
            strangers += 1;
            continue;
        }
        let now = Instant::now();
        let outcome = receiver.handle(&buffer[..length], now, |audio| sink.take(audio));
        match outcome {
            Outcome::Accepted | Outcome::Ignored => last_packet = now,
            Outcome::Invalid => {}
            Outcome::Restarted => {
                ending = "the sender restarted";
                break;
            }
        }
        let seconds = now.duration_since(started).as_secs_f64();
        if outcome != Outcome::Invalid && requester.receive(&buffer[..length], seconds) {
            sender = Some(from);
        }
        if let Some(sender) = sender {
            // If a request is lost, another one follows.
            requester.poll(seconds, |request| drop(socket.send_to(request, sender)));
        }
        // No audio comes out for the first packet, so there is time to set up.
        if source.is_none()
            && let Some(info) = receiver.info()
        {
            source = Some(from.ip());
            sink.channels = info.total_channels.into();
            let mask = if info.format == SampleFormat::Int24 {
                !0xFF
            } else {
                !0
            };
            sink.verify = options.verify.then_some((info.sample_rate, mask));
            println!(
                "Receiving {} channels at {} Hz from {from}",
                info.total_channels, info.sample_rate
            );
            if !options.no_save {
                println!("Saving to {}", folder.display());
                sink.saver = Some(Saver::new(&folder, info)?);
            }
        }
    }

    receiver.finish(|audio| sink.take(audio));
    let Some(info) = receiver.info() else {
        println!("No audio arrived.");
        return Ok(false);
    };
    let disk_drops = sink
        .saver
        .take()
        .map(Saver::finish)
        .transpose()?
        .unwrap_or(0);
    let report = receiver.report();
    let expected = report.received + report.missing;
    let samples = sink.frames * sink.channels as u64;
    let percent = |part: u64, whole: u64| part as f64 * 100.0 / whole.max(1) as f64;

    println!("\nFinished: {ending}");
    println!(
        "Audio:       {:.2} s on {} channels",
        sink.frames as f64 / f64::from(info.sample_rate),
        sink.channels
    );
    println!(
        "Packets:     {} received, {} lost ({:.3}%)",
        report.received,
        report.missing,
        percent(report.missing, expected)
    );
    println!(
        "             {} asked for again, {} of them arrived",
        requester.stats().asked.load(Relaxed),
        report.resent
    );
    println!(
        "             {} out of order, {} repeated, {} too late to use",
        report.out_of_order, report.duplicates, report.too_late
    );
    println!(
        "Extra delay: {:.1} ms typical, {:.1} ms for the slowest 1%, {:.1} ms at worst",
        report.delay_median_ms, report.delay_99_ms, report.delay_max_ms
    );
    println!(
        "Silence:     {:.3}% of the audio was missing",
        percent(sink.missing_samples, samples)
    );
    if report.skipped_frames > 0 {
        println!(
            "Skipped:     {} frames in long outages",
            report.skipped_frames
        );
    }
    if strangers + report.invalid + report.other_streams > 0 {
        println!(
            "Ignored:     {strangers} packets from other computers, {} invalid, {} from other streams",
            report.invalid, report.other_streams
        );
    }
    if disk_drops > 0 {
        println!("Disk:        {disk_drops} frames were not saved, because the disk was too slow");
    }
    if options.verify {
        match sink.wrong_samples {
            0 => println!("Check:       every sample that arrived is correct"),
            wrong => println!("Check:       {wrong} SAMPLES ARE WRONG"),
        }
    }
    Ok(sink.frames > 0
        && sink.missing_samples + sink.wrong_samples + disk_drops + report.skipped_frames == 0)
}
