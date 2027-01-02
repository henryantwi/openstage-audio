//! A whole practice system on one computer, to try the windows without any devices.
//!
//! It plays three computers: Stage with a console, Studio with a DAW, and Streaming with a
//! mix player. They have files and a network of their own, and nothing can be heard.
//!
//!     cargo run -p osa-desk --example practice -- <folder> [seconds]

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use osa_control::{SourceConfig, SystemCode};
use osa_desk::{Change, Director, Id, Result};
use osa_live::{
    Computer, Job, ListenConfig, Network, NetworkConfig, Piece, SendStats, SinkSetup, Source,
    load_code, save_code, save_labels, send, session_id,
};
use osa_protocol::SampleFormat;
use osa_transport::StreamConfig;

const NETWORK: &str = "47990";
const RATE: u32 = 48_000;
const BLOCK: usize = 48;
const CONSOLE_CHANNELS: u16 = 40;
const LABELS: [&str; 24] = [
    "Kick in",
    "Kick out",
    "Snare top",
    "Snare bottom",
    "Hi-hat",
    "Tom 1",
    "Tom 2",
    "Floor tom",
    "Overhead L",
    "Overhead R",
    "Bass DI",
    "Bass amp",
    "Guitar L",
    "Guitar R",
    "Keys L",
    "Keys R",
    "",
    "Lead vocal",
    "Backing 1",
    "Backing 2",
    "Backing 3",
    "Pastor",
    "Handheld 1",
    "Choir",
];

/// Makes channels that are as loud as those of a band, and some that are silent.
struct Band {
    channels: usize,
    frame: u64,
    due: bool,
    block: Vec<i32>,
}

impl Band {
    fn new(channels: u16) -> Self {
        let channels = channels.into();
        Self {
            channels,
            frame: 0,
            due: false,
            block: vec![0; channels * BLOCK],
        }
    }

    fn fill(&mut self) {
        for frame in self.block.chunks_exact_mut(self.channels) {
            let time = self.frame as f64 / f64::from(RATE);
            self.frame += 1;
            for (channel, sample) in frame.iter_mut().enumerate() {
                let place = channel as f64;
                let silent = channel % 7 == 6 || channel >= 30;
                let beat = (time * (0.6 + place * 0.13) + place * 0.37).fract();
                let loud = if silent {
                    0.0
                } else {
                    0.01 + 0.28 * (0.3 + 0.7 * (place * 0.71).sin().abs()) * (1.0 - beat).powi(3)
                };
                let wave = (time * (110.0 + 20.0 * place) * std::f64::consts::TAU).sin();
                *sample = (wave * loud * f64::from(i32::MAX)) as i32;
            }
        }
    }
}

impl Source for Band {
    fn tick(&mut self) {
        self.due = true;
    }

    fn max_lag(&self) -> Duration {
        Duration::from_millis(100)
    }

    fn read(&mut self) -> Option<Piece<'_>> {
        if !std::mem::take(&mut self.due) {
            return None;
        }
        self.fill();
        Some(Piece::Audio(&self.block))
    }
}

/// Runs a program of the system without any device, until `ended` says so.
fn play(
    program: &'static str,
    source: Option<(u16, u16)>,
    sink: Option<(u16, u16)>,
    mut ended: impl FnMut(&Network) -> bool,
) -> Result<()> {
    let network = Network::start(NetworkConfig {
        program,
        port: 0,
        sink: sink.map(|(sink_id, channels)| SinkSetup {
            sink_id,
            channels,
            from: None,
            adjustable: true,
            least_delay_ms: if sink_id == 0 { 5 } else { 20 },
        }),
        source: source.map(|(stream_id, _)| SourceConfig {
            stream_id,
            name: osa_control::stream_name(stream_id),
            channels: 0,
            sample_rate: RATE,
        }),
    })?;
    network.note("device", "WING (practice)");
    let quit = AtomicBool::new(false);
    std::thread::scope(|scope| {
        if let Some((stream_id, channels)) = source {
            let config = StreamConfig {
                device_id: network.device_id(),
                session_id: session_id(),
                stream_id,
                sample_rate: RATE,
                channels,
                frames_per_packet: BLOCK as u16,
                format: SampleFormat::Int24,
            };
            let (network, quit) = (&network, &quit);
            scope.spawn(move || {
                let (job, requests) = (Job::new(config, network.port()), network.port().requests());
                network.set_session(config.session_id, channels);
                send(
                    Band::new(channels),
                    &job,
                    &requests,
                    &SendStats::default(),
                    quit,
                );
            });
        }
        if let Some((_, channels)) = sink {
            const FRAMES: usize = 480;
            let (mut feed, _stats) = network.port().listen(ListenConfig {
                channels: channels.into(),
                sample_rate: RATE,
                delay: network.port().delay().unwrap_or(Duration::from_millis(100)),
                block: Duration::from_millis(10),
            });
            let quit = &quit;
            scope.spawn(move || {
                let mut out = vec![0; FRAMES * usize::from(channels)];
                let mut due = Instant::now();
                while !quit.load(Relaxed) {
                    // Like a real device, which skips what it was too late for.
                    due = due.max(Instant::now() - Duration::from_millis(50));
                    feed.render(due, &mut out);
                    due += Duration::from_millis(10);
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                }
            });
        }
        while !ended(&network) {
            std::thread::sleep(Duration::from_millis(50));
        }
        quit.store(true, Relaxed);
    });
    Ok(())
}

fn prepare(name: &str) -> Result<()> {
    if load_code()?.is_none() {
        save_code(&SystemCode::from_bytes(*b"practice!!"))?;
        Computer {
            name: name.into(),
            locked: false,
        }
        .save()?;
    }
    Ok(())
}

/// Starts this program again as another computer.
fn computer(folder: &Path, name: &str) -> Result<Child> {
    Ok(Command::new(std::env::current_exe()?)
        .arg(name)
        .env("OSA_FOLDER", folder.join(name))
        .env("PRACTICE_COMPUTER", name)
        .stdin(Stdio::piped())
        .spawn()?)
}

/// Whether whoever started this has gone.
fn alone() -> impl FnMut(&Network) -> bool {
    let (gone, is_gone) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        drop(gone);
    });
    move |_| is_gone.try_recv() == Err(std::sync::mpsc::TryRecvError::Disconnected)
}

/// Connects everything, unless somebody has changed that before.
fn connect() -> Result<()> {
    let mut director = Director::open(0.25)?;
    let found = director.run(Duration::from_secs(10), |director| {
        let view = director.view();
        view.sources.len() == 2 && view.destinations.len() == 2
    });
    if !found {
        return Err("the other computers were not found".into());
    }
    let view = director.view();
    for destination in &view.destinations {
        // The DAW plays the console, and the mix player plays the DAW.
        let Id { number, .. } = destination.id;
        let source = view
            .sources
            .iter()
            .find(|source| source.id.number == number);
        if let (Some(source), None) = (source, destination.source) {
            let change = Change::Connect {
                destination: destination.id,
                source: Some(source.id),
                source_name: Some(source.name.clone()),
                patch: Vec::new(),
                expected_revision: None,
            };
            println!("{}", director.change(change)?);
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    if let Ok(name) = std::env::var("PRACTICE_COMPUTER") {
        prepare(&name)?;
        return if name == "Stage" {
            if osa_live::load_labels(0)?.is_empty() {
                save_labels(0, &LABELS.map(String::from))?;
            }
            play("osa-send", Some((0, CONSOLE_CHANNELS)), None, alone())
        } else {
            play("osa-listen", None, Some((1, 2)), alone())
        };
    }
    let mut arguments = std::env::args().skip(1);
    let folder = arguments
        .next()
        .ok_or("say in which folder to keep its files")?;
    let folder = std::path::absolute(folder)?;
    let seconds: Option<u64> = arguments.next().map(|text| text.parse()).transpose()?;
    // SAFETY: nothing else runs yet.
    unsafe {
        std::env::set_var("OSA_TEST_NETWORK", NETWORK);
        std::env::set_var("OSA_FOLDER", folder.join("Studio"));
    }
    prepare("Studio")?;
    let others = [computer(&folder, "Stage")?, computer(&folder, "Streaming")?];
    println!(
        "To open a window in it, run this in PowerShell first:\n  $env:OSA_TEST_NETWORK = \
         \"{NETWORK}\"; $env:OSA_FOLDER = \"{}\"",
        folder.join("Studio").display()
    );
    let connecting = std::thread::spawn(|| connect().map_err(|err| err.to_string()));
    let started = Instant::now();
    play("driver", Some((1, 2)), Some((0, 48)), |_| {
        seconds.is_some_and(|seconds| started.elapsed().as_secs() >= seconds)
    })?;
    if let Ok(Err(problem)) = connecting.join() {
        eprintln!("Not connected: {problem}");
    }
    for mut other in others {
        drop(other.stdin.take());
        let _ = other.wait();
    }
    Ok(())
}
