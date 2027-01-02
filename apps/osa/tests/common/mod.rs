//! A computer for the tests, and a way to run `osa` on another one.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use osa_control::SourceConfig;
use osa_live::*;
use osa_protocol::SampleFormat;
use osa_transport::StreamConfig;

pub struct Tool {
    pub folder: PathBuf,
    pub network: u16,
}

impl Tool {
    /// Runs `osa`, types `input`, and returns whether it worked and what it printed.
    pub fn run(&self, arguments: &[&str], input: &str) -> (bool, String) {
        let mut program = Command::new(env!("CARGO_BIN_EXE_osa"))
            .args(arguments)
            .env("OSA_FOLDER", &self.folder)
            .env("OSA_TEST_NETWORK", self.network.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // It may end without reading everything.
        let _ = program.stdin.take().unwrap().write_all(input.as_bytes());
        let output = program.wait_with_output().unwrap();
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8(text).unwrap();
        println!("> osa {}\n{text}", arguments.join(" "));
        (output.status.success(), text)
    }

    pub fn works(&self, arguments: &[&str], input: &str, expected: &[&str]) -> String {
        let (worked, text) = self.run(arguments, input);
        assert!(worked, "{text}");
        for expected in expected {
            assert!(text.contains(expected), "no {expected:?} in {text}");
        }
        text
    }

    pub fn fails(&self, arguments: &[&str], input: &str, expected: &str) {
        let (worked, text) = self.run(arguments, input);
        assert!(!worked && text.contains(expected), "{text}");
    }
}

struct Silence(bool);

impl Source for Silence {
    fn tick(&mut self) {
        self.0 = true;
    }

    fn max_lag(&self) -> Duration {
        Duration::from_millis(100)
    }

    fn read(&mut self) -> Option<Piece<'_>> {
        std::mem::take(&mut self.0).then_some(Piece::Audio(&[0; 96]))
    }
}

pub fn free_port() -> u16 {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.local_addr().unwrap().port()
}

/// A computer called Stage, which sends a silent console and has speakers.
pub fn stage(folder: &Path, network: u16, work: impl FnOnce(&Network)) {
    // SAFETY: this is the only test, and nothing else runs yet.
    unsafe {
        std::env::set_var("OSA_FOLDER", folder);
        std::env::set_var("OSA_TEST_NETWORK", network.to_string());
    }
    let computer = Computer {
        name: "Stage".into(),
        locked: false,
    };
    computer.save().unwrap();
    let start = |sink, source| {
        let port = 0;
        Network::start(NetworkConfig {
            program: "test",
            port,
            sink,
            source,
        })
        .unwrap()
    };
    let _speakers = start(
        Some(SinkSetup {
            sink_id: 1,
            channels: 2,
            from: None,
            adjustable: true,
            least_delay_ms: 20,
        }),
        None,
    );
    let network = start(
        None,
        Some(SourceConfig {
            stream_id: 0,
            name: "console".into(),
            channels: 0,
            sample_rate: 48_000,
        }),
    );
    let config = StreamConfig {
        device_id: network.device_id(),
        session_id: session_id(),
        stream_id: 0,
        sample_rate: 48_000,
        channels: 2,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    };
    let (job, requests) = (Job::new(config, network.port()), network.port().requests());
    let (stats, quit) = (SendStats::default(), AtomicBool::new(false));
    std::thread::scope(|scope| {
        let (job, stats, quit) = (&job, &stats, &quit);
        scope.spawn(move || send(Silence(false), job, &requests, stats, quit));
        network.set_session(config.session_id, 2);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&network)));
        quit.store(true, Relaxed);
        if let Err(problem) = result {
            std::panic::resume_unwind(problem);
        }
    });
}
