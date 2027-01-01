//! Runs the real program and loses some of the packets on the way to it.

use std::io::{BufRead, BufReader, Read};
use std::net::UdpSocket;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use osa_protocol::{MAX_PACKET_LEN, SampleFormat};
use osa_test_signal::tone;
use osa_transport::{ResendQueue, StreamConfig, StreamSender, prioritise_thread};

#[test]
fn lost_packets_are_asked_for_and_strangers_do_not_matter() {
    let port = {
        let free = UdpSocket::bind("0.0.0.0:0").unwrap();
        free.local_addr().unwrap().port()
    };
    let mut program = Command::new(env!("CARGO_BIN_EXE_osa-receive"))
        .args(["--verify", "--no-save", "--port", &port.to_string()])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(program.stdout.take().unwrap());
    let mut line = String::new();
    while !line.starts_with("Waiting") {
        line.clear();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
    }

    let finished = AtomicBool::new(false);
    let mut text = String::new();
    std::thread::scope(|scope| {
        scope.spawn(|| send(port));
        // Junk from another address, which goes on after the sender stops.
        scope.spawn(|| {
            let stranger = UdpSocket::bind("127.0.0.2:0").unwrap();
            std::thread::sleep(Duration::from_secs(1));
            while !finished.load(Relaxed) {
                let _ = stranger.send_to(b"junk", ("127.0.0.1", port));
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let reader = scope.spawn(|| output.read_to_string(&mut text));
        let started = Instant::now();
        while !reader.is_finished() && started.elapsed().as_secs() < 15 {
            std::thread::sleep(Duration::from_millis(50));
        }
        let stopped = reader.is_finished();
        // Without this, a program that never stops would hang the test.
        if !stopped {
            program.kill().unwrap();
        }
        finished.store(true, Relaxed);
        assert!(stopped, "it must stop by itself");
    });
    assert!(program.wait().unwrap().success(), "{text}");
    assert!(text.contains("18000 received, 0 lost"), "{text}");
    assert!(text.contains("the sender stopped"), "{text}");
}

/// Sends 3 seconds of tones, losing 20 ms of them five times a second. Not near
/// the end, because nobody answers after that.
fn send(port: u16) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let transmit = |packet: &[u8]| drop(socket.send_to(packet, ("127.0.0.1", port)));
    let mut stream = StreamSender::new(StreamConfig {
        device_id: 1,
        session_id: 2,
        stream_id: 0,
        sample_rate: 48_000,
        channels: 48,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    });
    let blocks: Vec<Vec<i32>> = (0..10)
        .map(|n| {
            let frames = n * 48..(n + 1) * 48;
            let samples = frames.flat_map(|f| (0..48).map(move |ch| tone(ch, f, 48_000)));
            samples.collect()
        })
        .collect();
    let mut asked = ResendQueue::default();
    let mut request = [0; MAX_PACKET_LEN];
    prioritise_thread();
    let started = Instant::now();
    for n in 0..3000 {
        let due = Duration::from_millis(n);
        std::thread::sleep(due.saturating_sub(started.elapsed()));
        let lost = n < 2500 && (100..120).contains(&(n % 200));
        let block = &blocks[n as usize % 10];
        let sent = stream.send_block(block, |packet| {
            if !lost {
                transmit(packet);
            }
        });
        sent.unwrap();
        while let Ok((length, _)) = socket.recv_from(&mut request) {
            assert!(stream.request(&mut asked, &request[..length]));
        }
        stream.resend(&mut asked, transmit);
    }
}
