//! Programs that find each other through real sockets, files and threads, all on this
//! computer.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use osa_control::{Connection, Order, SourceConfig, SystemCode, Wanted};
use osa_live::*;
use osa_protocol::{Connect, Message, Outcome, SampleFormat, SinkStatus, StreamRef};
use osa_transport::StreamConfig;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// An empty folder and a network of its own.
struct Place {
    folder: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

fn place() -> Place {
    let guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = std::env::temp_dir().join(format!("osa-live-{:016x}", random_id()));
    let free = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let port = free.local_addr().unwrap().port();
    // SAFETY: nothing else in this process runs while this test has the lock.
    unsafe {
        std::env::set_var("OSA_FOLDER", &folder);
        std::env::set_var("OSA_TEST_NETWORK", port.to_string());
    }
    Place {
        folder,
        _guard: guard,
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn code() -> SystemCode {
    SystemCode::from_bytes([3; 10])
}

const SINK: u16 = 0;

fn sink(port: u16) -> Network {
    let sink = Some(SinkSetup {
        sink_id: SINK,
        channels: 2,
        from: None,
        adjustable: false,
        least_delay_ms: 5,
    });
    Network::start(NetworkConfig {
        program: "test",
        port,
        sink,
        source: None,
    })
    .unwrap()
}

/// Sends a constant signal until it is dropped.
struct Sender {
    network: Arc<Network>,
    quit: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Constant(Vec<i32>, bool);

impl Source for Constant {
    fn tick(&mut self) {
        self.1 = true;
    }

    fn max_lag(&self) -> Duration {
        Duration::from_millis(100)
    }

    fn read(&mut self) -> Option<Piece<'_>> {
        std::mem::take(&mut self.1).then_some(Piece::Audio(&self.0))
    }
}

impl Sender {
    fn start() -> Self {
        let source = Some(SourceConfig {
            stream_id: 0,
            name: "console".into(),
            channels: 2,
            sample_rate: 48_000,
        });
        let network = Network::start(NetworkConfig {
            program: "test",
            port: 0,
            sink: None,
            source,
        });
        let (network, quit) = (Arc::new(network.unwrap()), Arc::new(AtomicBool::new(false)));
        let (thread_network, thread_quit) = (Arc::clone(&network), Arc::clone(&quit));
        let thread = std::thread::spawn(move || {
            let config = StreamConfig {
                device_id: thread_network.device_id(),
                session_id: session_id(),
                stream_id: 0,
                sample_rate: 48_000,
                channels: 2,
                frames_per_packet: 48,
                format: SampleFormat::Int24,
            };
            thread_network.set_session(config.session_id, 2);
            let source = Constant(vec![1 << 20; 96], false);
            let job = Job::new(config, thread_network.port());
            let requests = thread_network.port().requests();
            send(source, &job, &requests, &SendStats::default(), &thread_quit);
        });
        Self {
            network,
            quit,
            thread: Some(thread),
        }
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.quit.store(true, Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

/// Plays until a sound comes out, or for as long as `limit`.
fn time_until_sound(feed: &mut Feed, limit: Duration) -> Option<Duration> {
    let started = Instant::now();
    let mut out = [0; 2 * 480];
    while started.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(10));
        feed.render(Instant::now(), &mut out);
        if out.iter().all(|&sample| sample == 1 << 20) {
            return Some(started.elapsed());
        }
    }
    None
}

fn listen(network: &Network) -> Feed {
    let config = ListenConfig {
        channels: 2,
        sample_rate: 48_000,
        delay: Duration::from_millis(50),
        block: Duration::from_millis(10),
    };
    network.port().listen(config).0
}

fn want(stream_id: u16) {
    let connection = Connection {
        revision: 1,
        wanted: Some(Wanted {
            stream: StreamRef {
                device_id: device_id().unwrap(),
                stream_id,
            },
            name: "here".into(),
            address: None,
        }),
        patch: Vec::new(),
    };
    save_connection(SINK, &connection).unwrap();
}

const LONG: Duration = Duration::from_secs(10);

#[test]
fn a_saved_connection_plays_and_survives_restarts() {
    let _place = place();
    save_code(&code()).unwrap();
    want(0);
    let receiver = sink(0);
    let mut feed = listen(&receiver);
    for _ in 0..2 {
        let sender = Sender::start();
        let time = time_until_sound(&mut feed, LONG).expect("no sound");
        println!("sound after {time:?}");
        assert!(time < Duration::from_secs(3), "{time:?}");
        assert_eq!(receiver.status().sink.status, SinkStatus::Playing);
        assert_eq!(sender.network.status().listeners.len(), 1);
        drop(sender);
        // Until what was played is through.
        while time_until_sound(&mut feed, Duration::from_millis(100)).is_some() {}
    }
    // It found out where the source is, and has written that down.
    let saved = load_connection(SINK).unwrap();
    assert!(saved.wanted.unwrap().address.is_some());
    assert_eq!(saved.revision, 1);

    // Stopping ends the audio at once, and quickly.
    let sender = Sender::start();
    time_until_sound(&mut feed, LONG).expect("no sound");
    let started = Instant::now();
    drop(receiver);
    let time = started.elapsed();
    println!("stopped in {time:?}");
    assert!(time < Duration::from_millis(300), "{time:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(sender.network.status().listeners.len(), 0);
}

#[test]
fn instructions_arrive_and_are_saved() {
    let _place = place();
    save_code(&code()).unwrap();
    let (sender, receiver) = (Sender::start(), sink(0));
    let mut feed = listen(&receiver);
    let quarter = Duration::from_millis(250);
    assert_eq!(time_until_sound(&mut feed, quarter), None);

    let mut desk = Desk::open(Some(code().key())).unwrap();
    let complete = |c: &osa_control::Controller| {
        c.found().filter(|found| !found.records.is_empty()).count() == 2
    };
    assert!(desk.run(LONG, complete));
    let port = receiver.port().number();
    let order = |source: Option<u16>, expected_revision| Order {
        device_id: device_id().unwrap(),
        port,
        message: Message::Connect(Connect {
            sink_id: SINK,
            expected_revision,
            source: source.map(|stream_id| StreamRef {
                device_id: device_id().unwrap(),
                stream_id,
            }),
            name: "Stage".into(),
            patch: Vec::new(),
        }),
    };
    desk.controller.give(order(Some(0), 0), desk.now());
    assert!(desk.run(LONG, |c| c.outcome().is_some()));
    assert_eq!(desk.controller.outcome(), Some(Outcome::Ok));
    assert!(time_until_sound(&mut feed, LONG).is_some());
    let saved = load_connection(SINK).unwrap();
    assert_eq!(saved.wanted.unwrap().name, "Stage");

    desk.controller.give(order(None, 1), desk.now());
    assert!(desk.run(LONG, |c| c.outcome().is_some()));
    assert_eq!(desk.controller.outcome(), Some(Outcome::Ok));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(time_until_sound(&mut feed, quarter), None);
    assert_eq!(load_connection(SINK).unwrap().wanted, None);

    // Another code sees only strangers.
    let other = SystemCode::from_bytes([4; 10]).key();
    let mut stranger = Desk::open(Some(other)).unwrap();
    assert!(stranger.run(LONG, |c| !c.strangers().is_empty()));
    assert_eq!(stranger.controller.found().count(), 0);
    drop(sender);
}

#[test]
fn a_code_takes_effect_while_running() {
    let _place = place();
    want(0);
    let (_sender, receiver) = (Sender::start(), sink(0));
    let mut feed = listen(&receiver);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!receiver.status().has_key);
    save_code(&code()).unwrap();
    let time = time_until_sound(&mut feed, LONG).expect("no sound");
    assert!(time < Duration::from_secs(5), "{time:?}");
}

#[test]
fn without_a_code_anyone_is_heard_but_never_if_it_is_damaged() {
    let place = place();
    for damaged in [false, true] {
        if damaged {
            std::fs::write(place.folder.join("system-code.bin"), "junk").unwrap();
        }
        let receiver = sink(0);
        let mut feed = listen(&receiver);
        // Somebody who only knows the address, as older versions did.
        let sender = Sender::start();
        let address = ([127, 0, 0, 1], receiver.port().number()).into();
        sender.network.set_fixed_target(address);
        let heard = time_until_sound(&mut feed, Duration::from_secs(2)).is_some();
        assert_eq!(heard, !damaged);
        if damaged {
            assert_eq!(receiver.status().sink.status, SinkStatus::Unreadable);
            assert!(receiver.port().stray().is_some());
        }
    }
}

/// Opens a file so that nobody else can, as some virus scanners and backups do.
#[cfg(windows)]
fn occupy(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).share_mode(0).open(path).unwrap()
}

#[test]
#[cfg(windows)]
fn files_that_cannot_be_read_for_a_moment_are_read_later() {
    let place = place();
    save_code(&code()).unwrap();
    want(0);
    let _sender = Sender::start();
    for file in ["system-code.bin", "connection-0.txt"] {
        let occupied = occupy(&place.folder.join(file));
        let receiver = sink(0);
        let mut feed = listen(&receiver);
        let before = time_until_sound(&mut feed, Duration::from_millis(1500));
        assert_eq!(before, None, "{file}");
        assert_eq!(receiver.status().sink.status, SinkStatus::Unreadable);
        drop(occupied);
        let time = time_until_sound(&mut feed, LONG).expect(file);
        assert!(time < Duration::from_secs(3), "{file}: {time:?}");
    }
    // The same for a program that runs already, when its code is replaced.
    let receiver = sink(0);
    let mut feed = listen(&receiver);
    time_until_sound(&mut feed, LONG).expect("no sound");
    save_code(&SystemCode::from_bytes([4; 10])).unwrap();
    save_code(&code()).unwrap();
    let occupied = occupy(&place.folder.join("system-code.bin"));
    std::thread::sleep(Duration::from_millis(1500));
    drop(occupied);
    std::thread::sleep(Duration::from_millis(1200));
    assert!(time_until_sound(&mut feed, LONG).is_some());
}

/// Anyone on the network can send anything to the port that all programs share.
#[test]
fn a_flood_does_not_keep_programs_from_finding_each_other() {
    let _place = place();
    save_code(&code()).unwrap();
    want(0);
    let receiver = sink(0);
    let mut feed = listen(&receiver);
    let (quit, sent) = (AtomicBool::new(false), AtomicU64::new(0));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            socket.set_broadcast(true).unwrap();
            let to = ("127.255.255.255", discovery_port());
            let started = Instant::now();
            for n in 1_u64.. {
                if quit.load(Relaxed) {
                    return;
                }
                socket.send_to(&[0x4F; 200], to).unwrap();
                sent.store(n, Relaxed);
                // 20,000 each second.
                if n.is_multiple_of(40) {
                    let due = Duration::from_micros(n * 50);
                    std::thread::sleep(due.saturating_sub(started.elapsed()));
                }
            }
        });
        std::thread::sleep(Duration::from_secs(3));
        let _sender = Sender::start();
        let time = time_until_sound(&mut feed, LONG);
        quit.store(true, Relaxed);
        println!("sound after {time:?}, {} junk packets", sent.load(Relaxed));
        assert!(time.expect("no sound") < Duration::from_secs(2));
    });
}

#[test]
fn only_one_program_gets_a_port() {
    let _place = place();
    let first = sink(0);
    let port = first.port().number();
    let config = || NetworkConfig {
        program: "test",
        port,
        sink: None,
        source: None,
    };
    let problem = Network::start(config()).err().unwrap();
    assert!(problem.contains("in use"), "{problem}");
    drop(first);
    assert!(Network::start(config()).is_ok());
}

#[test]
fn identities_are_made_once_and_never_replaced() {
    let place = place();
    let ids: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| device_id().unwrap()))
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:x?}");
    std::fs::write(place.folder.join("device-id.txt"), "").unwrap();
    assert!(device_id().is_err());
}
