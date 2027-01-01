//! Runs the real program, next to a computer that lives in this test.

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::Duration;

use osa_control::{SourceConfig, SystemCode};
use osa_live::*;
use osa_protocol::{Announcement, SampleFormat};
use osa_transport::StreamConfig;

struct Tool {
    folder: PathBuf,
    network: u16,
}

impl Tool {
    /// Runs `osa`, types `input`, and returns whether it worked and what it printed.
    fn run(&self, arguments: &[&str], input: &str) -> (bool, String) {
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

    fn works(&self, arguments: &[&str], input: &str, expected: &[&str]) -> String {
        let (worked, text) = self.run(arguments, input);
        assert!(worked, "{text}");
        for expected in expected {
            assert!(text.contains(expected), "no {expected:?} in {text}");
        }
        text
    }

    fn fails(&self, arguments: &[&str], input: &str, expected: &str) {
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

fn free_port() -> u16 {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.local_addr().unwrap().port()
}

fn code_in(text: &str) -> String {
    let is_code = |word: &&str| word.len() == 23 && word.matches('-').count() == 3;
    text.split_whitespace().find(is_code).unwrap().to_owned()
}

/// A computer called Stage, which sends a silent console and has speakers.
fn stage(folder: &Path, network: u16, work: impl FnOnce(&Network)) {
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
        Network::start(NetworkConfig { port, sink, source }).unwrap()
    };
    let _speakers = start(
        Some(SinkSetup {
            sink_id: 1,
            channels: 2,
            from: None,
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

/// A computer that says it is there, and then answers nothing.
struct Hall(Arc<AtomicBool>, Option<JoinHandle<()>>);

impl Hall {
    fn new(code: &str, network: u16) -> Self {
        let key = SystemCode::parse(code).unwrap().key();
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_broadcast(true).unwrap();
        let SocketAddr::V4(address) = socket.local_addr().unwrap() else {
            unreachable!()
        };
        let announcement = Announcement {
            device_id: random_id(),
            key_tag: key.tag,
            run_id: 1,
            address,
            asking: false,
            leaving: false,
            sources: 1,
            sinks: 0,
            revision: 1,
            name: "Hall".into(),
        };
        let packet = announcement.encode(|content| key.sign(content)).unwrap();
        let quit = Arc::new(AtomicBool::new(false));
        let ended = Arc::clone(&quit);
        let thread = std::thread::spawn(move || {
            while !ended.load(Relaxed) {
                socket
                    .send_to(&packet, ("127.255.255.255", network))
                    .unwrap();
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        Self(quit, Some(thread))
    }
}

impl Drop for Hall {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
        self.1.take().unwrap().join().unwrap();
    }
}

#[test]
fn computers_are_paired_connected_and_disconnected() {
    let folder = std::env::temp_dir().join(format!("osa-tool-{:016x}", random_id()));
    let network = free_port();
    let tool = |name: &str| Tool {
        folder: folder.join(name),
        network,
    };
    let (stage_tool, desk) = (tool("stage"), tool("desk"));
    stage(&folder.join("stage"), network, |stage| {
        desk.fails(&["list"], "", "osa pair");
        // The first computer makes a code, and the second one types it in.
        let text = stage_tool.works(&["pair"], "n\n", &["without one yet: Stage", "Saved"]);
        let code = code_in(&text);
        stage_tool.works(&["code"], "", &[&code]);
        stage_tool.works(&["pair"], "", &["already has"]);
        let wrong = code.replace(&code[..1], if code.starts_with('7') { "8" } else { "7" });
        let typed = format!("y\n{wrong}\n{}\n", code.to_lowercase());
        let expected = [
            "with a system code: Stage",
            "typing mistake",
            "same code: Stage",
        ];
        desk.works(&["pair"], &typed, &expected);

        let expected = [
            "1. Stage/console: 2 channels",
            "1. Stage/speakers: not connected",
        ];
        desk.works(&["list"], "", &expected);
        desk.fails(
            &["connect", "stage", "studio"],
            "",
            "there is no \"studio\"",
        );
        desk.works(&["connect"], "9\n1\nstage\n", &["from 1 to 1", "It works"]);
        assert_eq!(stage.status().listeners.len(), 1);
        desk.works(&["list"], "", &["Stage/speakers: playing Stage/console"]);

        stage_tool.works(&["name", "Big Stage"], "", &[]);
        stage_tool.fails(&["name", "a/b"], "", "without /");
        stage_tool.works(&["lock"], "", &[]);
        std::thread::sleep(Duration::from_millis(1500));
        desk.fails(&["disconnect", "big stage"], "", "osa unlock");
        stage_tool.works(&["unlock"], "", &[]);
        std::thread::sleep(Duration::from_millis(1500));
        desk.works(
            &["disconnect", "big stage/speakers"],
            "",
            &["is disconnected"],
        );
        assert_eq!(stage.status().listeners.len(), 0);

        // The DAW on the second computer is closed.
        std::fs::write(folder.join("desk").join("status.txt"), "").unwrap();
        desk.works(&["name", "Desk"], "", &[]);
        let expected = ["Desk/inputs will play Big Stage/console when it is opened"];
        desk.works(&["connect", "big stage", "desk/inputs"], "", &expected);
        let expected = ["Desk/inputs: closed, and will play Big Stage/console"];
        desk.works(&["list"], "", &expected);
        // An address in the driver's settings wins, so nobody should think otherwise.
        let settings = folder.join("desk").join("settings.txt");
        std::fs::write(&settings, "from = 192.168.1.20").unwrap();
        desk.works(&["list"], "", &["closed, and set by an address"]);
        let disconnect = ["disconnect", "desk/inputs"];
        desk.fails(&disconnect, "", "an address in that computer's settings");
        // Its port counts too.
        let port = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let text = format!("port = {}", port.local_addr().unwrap().port());
        std::fs::write(&settings, text).unwrap();
        desk.fails(&disconnect, "", "another program uses its port");
        drop(port);
        desk.works(&disconnect, "", &["Desk/inputs is disconnected"]);

        // A firewall lets announcements through, but nothing that is sent to Hall.
        let hall = Hall::new(&code, network);
        let expected = "Hall was found, but does not answer";
        desk.works(&["list"], "", &[expected]);
        desk.works(&["check"], "", &["PROBLEM: Hall was found"]);
        drop(hall);

        // A new code cuts this computer off from the others.
        desk.works(
            &["pair", "--new"],
            "n\ny\n",
            &["audio between it", "If it is yours", "Saved"],
        );
        let expected = ["Big Stage was found too, but it has another system code"];
        desk.works(&["list"], "", &expected);
        let expected = ["Other computers found: none", "another system code"];
        desk.works(&["check"], "", &expected);
    });
    std::fs::remove_dir_all(folder).unwrap();
}
