//! Records every input channel of an audio device to its own WAV file.

mod simulate;

use std::error::Error;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpal::{Device, I24, SampleFormat, SizedSample, StreamConfig};
use osa_input::{choose_config, describe, find_device, listen, meter_rows};
use osa_recorder::{Pcm, Stats};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "\
Records every input channel of an audio device to its own WAV file.

Usage: osa-capture [options]

  --device <name>   Device to record, by any part of its name
                    (default: the system's default input)
  --host <name>     Only look in this audio system, such as ASIO or WASAPI
  --channels <n>    Channel count (default: the most the device offers)
  --rate <hz>       Sample rate (default: 48000)
  --seconds <n>     Stop after this long (default: until Ctrl+C)
  --out <folder>    New folder for the WAV files (default: recordings/<time>)
  --simulate <n>    Record n channels of test tones instead of a device";

struct Options {
    device: Option<String>,
    host: Option<String>,
    channels: Option<u16>,
    rate: u32,
    seconds: Option<f64>,
    out: Option<PathBuf>,
    simulate: Option<u16>,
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

/// Returns whether the recording finished without problems.
fn run() -> Result<bool> {
    let Some(options) = parse_options(std::env::args().skip(1))? else {
        println!("{USAGE}");
        return Ok(true);
    };

    let quit = Arc::new(AtomicBool::new(false));
    let on_ctrl_c = Arc::clone(&quit);
    ctrlc::set_handler(move || on_ctrl_c.store(true, Relaxed))?;

    if let Some(channels) = options.simulate {
        println!("Source: simulated test tones");
        let session = Session::new(&options, channels.into(), options.rate, quit)?;
        return session.record::<i32, _>(|feeder, _, quit| {
            let (channels, rate) = (channels.into(), options.rate);
            let quit = Arc::clone(quit);
            let source = std::thread::spawn(move || simulate::run(feeder, channels, rate, &quit));
            Ok(Source::Simulated(source))
        });
    }

    let device = find_device(options.host.as_deref(), options.device.as_deref())?;
    let config = choose_config(&device, options.channels, options.rate)?;
    println!("Source: {}", describe(&device)?);
    let session = Session::new(
        &options,
        config.channels().into(),
        config.sample_rate(),
        quit,
    )?;
    match config.sample_format() {
        SampleFormat::I16 => session.record_device::<i16>(&device, config.config()),
        SampleFormat::I24 => session.record_device::<I24>(&device, config.config()),
        SampleFormat::I32 => session.record_device::<i32>(&device, config.config()),
        SampleFormat::F32 => session.record_device::<f32>(&device, config.config()),
        other => Err(format!("sample format {other} is not supported").into()),
    }
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Option<Options>> {
    let mut options = Options {
        device: None,
        host: None,
        channels: None,
        rate: 48_000,
        seconds: None,
        out: None,
        simulate: None,
    };
    while let Some(flag) = args.next() {
        if flag == "--help" || flag == "-h" {
            return Ok(None);
        }
        let mut value = || args.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--device" => options.device = Some(value()?),
            "--host" => options.host = Some(value()?),
            "--channels" => options.channels = Some(positive(&flag, &value()?)?),
            "--rate" => options.rate = positive(&flag, &value()?)?,
            "--seconds" => options.seconds = Some(positive(&flag, &value()?)?),
            "--out" => options.out = Some(value()?.into()),
            "--simulate" => options.simulate = Some(positive(&flag, &value()?)?),
            _ => return Err(format!("unknown option {flag}\n\n{USAGE}").into()),
        }
    }
    Ok(Some(options))
}

fn positive<T: std::str::FromStr + PartialOrd + Default>(flag: &str, value: &str) -> Result<T> {
    match value.parse::<T>() {
        Ok(number) if number > T::default() => Ok(number),
        _ => Err(format!("{flag} needs a number above zero, not {value:?}").into()),
    }
}

enum Source {
    Device(cpal::Stream),
    Simulated(std::thread::JoinHandle<()>),
}

struct Session {
    folder: PathBuf,
    channels: usize,
    rate: u32,
    limit: Option<Duration>,
    stats: Arc<Stats>,
    /// Set by a stream error that recording cannot continue after.
    fatal: Arc<OnceLock<cpal::Error>>,
    quit: Arc<AtomicBool>,
}

impl Session {
    fn new(options: &Options, channels: usize, rate: u32, quit: Arc<AtomicBool>) -> Result<Self> {
        let folder = match &options.out {
            Some(folder) => folder.clone(),
            None => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
                PathBuf::from("recordings").join(now.to_string())
            }
        };
        if folder.exists() {
            return Err(format!("{} already exists", folder.display()).into());
        }
        Ok(Self {
            folder,
            channels,
            rate,
            limit: options
                .seconds
                .map(Duration::try_from_secs_f64)
                .transpose()?,
            stats: Arc::new(Stats::new(channels)),
            fatal: Arc::new(OnceLock::new()),
            quit,
        })
    }

    fn record_device<T: Pcm + SizedSample>(
        &self,
        device: &Device,
        config: StreamConfig,
    ) -> Result<bool> {
        self.record::<T, _>(|mut feeder, fatal, _| {
            let push = move |samples: &[T]| feeder.push(samples);
            let stream = listen(device, config, &self.stats, fatal, push)?;
            Ok(Source::Device(stream))
        })
    }

    fn record<T: Pcm, F>(&self, start: F) -> Result<bool>
    where
        F: FnOnce(
            osa_recorder::Feeder<T>,
            &Arc<OnceLock<cpal::Error>>,
            &Arc<AtomicBool>,
        ) -> Result<Source>,
    {
        let bytes_per_second = self.channels * self.rate as usize * usize::from(T::BITS / 8);
        println!(
            "Format: {} channels, {} Hz, {}-bit{}",
            self.channels,
            self.rate,
            T::BITS,
            if T::FORMAT == osa_recorder::SampleFormat::Float {
                " float"
            } else {
                ""
            }
        );
        println!(
            "Saving to: {} ({:.1} GB per hour)\n",
            self.folder.display(),
            bytes_per_second as f64 * 3600.0 / 1e9
        );
        std::fs::create_dir_all(&self.folder)?;
        let (feeder, recorder) = osa_recorder::create::<T>(
            &self.folder,
            self.channels,
            self.rate,
            Arc::clone(&self.stats),
        )?;
        let writer = std::thread::spawn(move || recorder.run());

        let source = start(feeder, &self.fatal, &self.quit);
        if source.is_ok() {
            self.wait(|| writer.is_finished());
        }

        // Stop the audio first, then let the writer empty the buffer.
        self.quit.store(true, Relaxed);
        let source = source.map(|source| match source {
            Source::Device(stream) => drop(stream),
            Source::Simulated(thread) => thread.join().expect("the simulator panicked"),
        });
        self.stats.stop.store(true, Release);
        let written = writer.join().expect("the writer thread panicked");
        source?;
        written.map_err(|err| format!("could not write the recording: {err}"))?;
        Ok(self.report())
    }

    /// Shows meters until the time limit, Ctrl+C or a failure.
    fn wait(&self, writer_failed: impl Fn() -> bool) {
        let started = Instant::now();
        let live = std::io::stdout().is_terminal();
        let mut drawn = false;
        while !self.quit.load(Relaxed) && self.fatal.get().is_none() && !writer_failed() {
            let mut pause = Duration::from_millis(200);
            if let Some(limit) = self.limit {
                let left = limit.saturating_sub(started.elapsed());
                if left.is_zero() {
                    break;
                }
                pause = pause.min(left);
            }
            std::thread::sleep(pause);
            if live {
                let rows = meter_rows(&self.stats.take_live_peaks());
                if drawn {
                    print!("\x1b[{}A", rows.len() + 1);
                }
                for row in rows {
                    println!("\x1b[2K{row}");
                }
                println!(
                    "\x1b[2K{:.0} s, {} frames dropped, {} glitches (Ctrl+C to stop)",
                    started.elapsed().as_secs_f64(),
                    self.stats.dropped_frames.load(Relaxed),
                    self.stats.glitches(),
                );
                let _ = std::io::stdout().flush();
                drawn = true;
            }
        }
    }

    fn report(&self) -> bool {
        let frames = self.stats.captured_frames.load(Relaxed);
        let dropped = self.stats.dropped_frames.load(Relaxed);
        let glitches = self.stats.glitches();
        let peaks = self.stats.overall_peaks();
        println!("\nPeak level of each channel:");
        for row in meter_rows(&peaks) {
            println!("{row}");
        }
        println!(
            "\nRecorded {frames} frames ({:.2} s) on {} channels",
            frames as f64 / f64::from(self.rate),
            self.channels
        );
        println!("Dropped frames: {dropped}, glitches reported by the system: {glitches}");
        if glitches > 0 {
            println!("First glitches at: {}", self.stats.glitch_times(self.rate));
        }
        let silent = peaks.iter().filter(|&&peak| peak == 0.0).count();
        if frames > 0 && silent == peaks.len() {
            println!("Every channel is completely silent. Check that the input is not muted.");
        } else if frames > 0 && silent > 0 {
            println!("Completely silent channels: {silent}");
        }
        if let Some(err) = self.fatal.get() {
            println!("Stopped early: {err}");
        }
        if frames == 0 {
            println!("No audio arrived from the device.");
        }
        self.fatal.get().is_none() && dropped == 0 && glitches == 0 && frames > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Options>> {
        parse_options(args.iter().map(ToString::to_string))
    }

    #[test]
    fn options_are_read() {
        let options = parse(&["--device", "wing", "--seconds", "1.5"])
            .unwrap()
            .unwrap();
        assert_eq!(options.device.as_deref(), Some("wing"));
        assert_eq!(options.seconds, Some(1.5));
        assert_eq!(options.rate, 48_000);
    }

    #[test]
    fn bad_options_are_rejected() {
        for args in [
            &["--simulate", "0"][..],
            &["--rate"],
            &["--seconds", "-1"],
            &["--nope"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
